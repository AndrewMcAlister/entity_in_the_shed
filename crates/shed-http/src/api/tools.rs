//! The chat turn's tool loop: discover, offer, execute, repeat.
//!
//! One turn is one conversation with the engine: the discovered MCP tools go
//! out as the request's `tools` array, and a reply that asks for tool calls
//! is answered with `role:"tool"` messages carrying each call's result —
//! `call_mctrader_mcp_tool` (`agent.py:2072`) on the McTrader side, the same
//! call on the market data side — until the model replies in text. The loop
//! is bounded: past the cap the model gets one last turn without tools, so
//! it answers instead of asking for more.
//!
//! Session tokens ride along the way they do in the source: a tool whose
//! schema declares a credential argument is given the caller's cached token
//! for that service (`call_mctrader_mcp_tool`'s injection, `agent.py:2078`).

use serde_json::{json, Value};
use shed_config::McpConfig;
use shed_conversation::HistoryMessage;
use shed_llm::{ChatCompletion, LmTransport, ToolCall};
use shed_mcp::McpTool;
use shed_text::text_or_empty;

use crate::state::AppCore;

/// The rounds one turn may spend on tool calls before the model must answer
/// in text. The source's own cap arrives with the 4f-2 port; three is this
/// slice's number, recorded in `docs/PARITY.md`.
pub const MAX_TOOL_ROUNDS: usize = 3;

const DEGENERATE_REPLY_FALLBACK: &str =
    "I'm sorry, I couldn't form a coherent reply. Please try again.";

/// Which MCP service offers a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    McpTrader,
    Mds,
}

impl Service {
    fn config<'a>(&self, state: &'a AppCore) -> &'a McpConfig {
        match self {
            Self::McpTrader => &state.config.mcp,
            Self::Mds => &state.config.mds_mcp,
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::McpTrader => "McTrader",
            Self::Mds => "market data",
        }
    }
}

/// A discovered tool and the service that offers it.
pub struct DiscoveredTool {
    pub service: Service,
    pub tool: McpTool,
}

/// The tools both configured services offer, cached per service URL. A
/// service whose block is unconfigured or unreachable is skipped, not fatal:
/// the turn answers without those tools, as the source's empty listing does.
/// `login` is never offered — it is the password door's, not the model's.
///
/// The market data service's MCP surface is behind the estate password, so
/// its session carries the caller's cached bearer; McTrader's MCP takes its
/// credential in-band (see `inject_token`) and needs no bearer.
pub async fn discover_tools(state: &AppCore, client_ip: Option<&str>) -> Vec<DiscoveredTool> {
    let mut out = Vec::new();
    for service in [Service::McpTrader, Service::Mds] {
        let config = service.config(state);
        if shed_mcp::preflight(config).is_err() {
            continue;
        }
        let bearer = bearer_for(state, service, client_ip);
        match state.mcp_tools().tools_for(config, bearer.as_deref()).await {
            Ok(tools) => out.extend(
                tools
                    .into_iter()
                    .filter(|tool| tool.name != "login")
                    .map(|tool| DiscoveredTool { service, tool }),
            ),
            Err(error) => {
                tracing::warn!("MCP tool listing failed for {}: {error}", service.label())
            }
        }
    }
    out
}

/// The discovered tools as the engine's `tools` array.
pub fn openai_tools(tools: &[DiscoveredTool]) -> Value {
    Value::Array(
        tools
            .iter()
            .map(|entry| {
                json!({
                    "type": "function",
                    "function": {
                        "name": entry.tool.name,
                        "description": entry.tool.description,
                        "parameters": entry.tool.input_schema,
                    },
                })
            })
            .collect(),
    )
}

/// What one chat turn hands the loop: who answers, in which style, with what
/// history behind it and whose session is asking.
///
/// A struct rather than an argument list because a turn's prompt is one value:
/// the route builds it once and the loop reads it on every round.
pub struct TurnRequest<'a> {
    /// The model the engine is asked to answer with.
    pub model: &'a str,
    /// The turn's one system message.
    pub system: &'a str,
    /// The conversation as the model should see it — the remembered profile and
    /// summaries plus the exact tail of earlier turns
    /// (`shed_conversation::conversation_history`) — which goes between the
    /// system message and the user's own words, in that order.
    pub history: &'a [HistoryMessage],
    /// The words this turn answers.
    pub user_message: &'a str,
    /// The normalised delivery style the turn runs in: it picks the sampler
    /// temperature the request carries.
    pub response_mode: &'a str,
    /// The caller's address, which keys the cached MCP session tokens.
    pub client_ip: Option<&'a str>,
}

/// One turn: the loop above, ending in the reply text.
pub async fn run_tool_loop(
    state: &AppCore,
    turn: &TurnRequest<'_>,
    discovered: &[DiscoveredTool],
) -> Result<String, String> {
    let transport = LmTransport::new(&state.config.lm);
    let timeout = state
        .config
        .lm
        .reply_timeout_seconds
        .and_then(|seconds| u64::try_from(seconds).ok())
        .map(std::time::Duration::from_secs);
    let tools_payload = openai_tools(discovered);
    let has_tools = !discovered.is_empty();
    let mut messages =
        vec![json!({"role": "system", "content": system_guidance(turn.system, has_tools)})];
    // Keep the stored transcript intact, but never feed a known-degenerate
    // assistant turn back into the model as though it were a coherent memory.
    messages.extend(
        turn.history
            .iter()
            .filter(|message| {
                message.role.as_str() != "assistant"
                    || !shed_chat::looks_like_degenerate_reply(&message.content)
            })
            .map(|message| json!({"role": message.role, "content": message.content})),
    );
    messages.push(json!({"role": "user", "content": turn.user_message}));

    for _ in 0..MAX_TOOL_ROUNDS {
        let payload = engine_payload(state, turn, &messages, &tools_payload, has_tools);
        let completion = call(&transport, &payload, timeout).await?;
        if completion.tool_calls.is_empty() {
            if shed_chat::looks_like_degenerate_reply(&completion.content) {
                return recover_degenerate_reply(state, turn, &transport, timeout).await;
            }
            return Ok(reply_text(&completion));
        }
        messages.push(assistant_message(&completion));
        for call in &completion.tool_calls {
            let content = execute_tool_call(state, discovered, call, turn.client_ip).await;
            messages.push(json!({"role": "tool", "tool_call_id": call.id, "content": content}));
        }
    }
    // The cap is reached: one last turn without tools, so the model answers
    // in text instead of asking for more.
    let payload = engine_payload(state, turn, &messages, &tools_payload, false);
    let completion = call(&transport, &payload, timeout).await?;
    if shed_chat::looks_like_degenerate_reply(&completion.content) {
        return recover_degenerate_reply(state, turn, &transport, timeout).await;
    }
    Ok(reply_text(&completion))
}

async fn call(
    transport: &LmTransport,
    payload: &Value,
    timeout: Option<std::time::Duration>,
) -> Result<ChatCompletion, String> {
    shed_llm::call_chat_completion(transport, payload, timeout)
        .await
        .map_err(|error| error.to_string())
}

/// One recovery attempt for a reply that is already unreadable. The stored
/// transcript is not changed; this request simply does not feed the bad history
/// back to the model and asks for a short, plain-language answer.
async fn recover_degenerate_reply(
    state: &AppCore,
    turn: &TurnRequest<'_>,
    transport: &LmTransport,
    timeout: Option<std::time::Duration>,
) -> Result<String, String> {
    let recovery_system = format!(
        "{}\n\nRecovery instruction: return one short, coherent reply in plain language. Do not repeat characters or generate numeric noise.",
        turn.system
    );
    let recovery_messages = vec![
        json!({"role": "system", "content": recovery_system}),
        json!({"role": "user", "content": turn.user_message}),
    ];
    let no_tools = Value::Array(Vec::new());
    let mut payload = engine_payload(state, turn, &recovery_messages, &no_tools, false);
    let budget = state
        .config
        .lm
        .num_predict
        .min(state.config.lm.max_generation)
        .min(512);
    payload["max_tokens"] = json!(budget);
    payload["max_new_tokens"] = json!(budget);
    payload["temperature"] = json!(state.config.lm.sampler.normal_temperature);

    match call(transport, &payload, timeout).await {
        Ok(completion)
            if completion.tool_calls.is_empty()
                && !shed_chat::looks_like_degenerate_reply(&completion.content) =>
        {
            Ok(reply_text(&completion))
        }
        Ok(_) => Ok(DEGENERATE_REPLY_FALLBACK.to_owned()),
        Err(error) => {
            tracing::warn!("degenerate reply recovery failed: {error}");
            Ok(DEGENERATE_REPLY_FALLBACK.to_owned())
        }
    }
}

fn engine_payload(
    state: &AppCore,
    turn: &TurnRequest<'_>,
    messages: &[Value],
    tools: &Value,
    allow_tools: bool,
) -> Value {
    let engine = &state.config.lm;
    let sampler = &engine.sampler;
    let budget = engine.num_predict.min(engine.max_generation);
    let mut payload = json!({
        "model": turn.model,
        "messages": messages,
        "max_tokens": budget,
        "max_new_tokens": budget,
        "temperature": sampler.temperature_for(turn.response_mode),
        "stream": false,
        "chat_template_kwargs": {"enable_thinking": false},
    });
    // The anti-repetition samplers, sent explicitly — the zero values included —
    // so sampling does not drift if the engine's preset for the model is edited
    // (`agent.py:7022-7039`). These are llama.cpp's own field names; the engine
    // maps `repeat_last_n` to `penalty_last_n` and so on. They reach the prompt's
    // own tokens as well as the new ones, because the engine replays the prompt
    // through the sampler before it generates.
    payload["repeat_penalty"] = json!(sampler.repeat_penalty);
    payload["repeat_last_n"] = json!(sampler.repeat_last_n);
    payload["presence_penalty"] = json!(sampler.presence_penalty);
    payload["frequency_penalty"] = json!(sampler.frequency_penalty);
    payload["dry_multiplier"] = json!(sampler.dry_multiplier);
    payload["dry_base"] = json!(sampler.dry_base);
    payload["dry_allowed_length"] = json!(sampler.dry_allowed_length);
    payload["dry_penalty_last_n"] = json!(sampler.dry_penalty_last_n);
    // Already merged with the defaults and capped at the engine's limit when the
    // config was read, so what goes out here is short enough to be accepted.
    payload["stop"] = json!(sampler.stop_tokens);
    if allow_tools {
        payload["tools"] = tools.clone();
    }
    payload
}

/// The source's prompt, plus one line when tools are on the table: the
/// model has the schemas, and this is the nudge to use them.
fn system_guidance(system: &str, has_tools: bool) -> String {
    if !has_tools {
        return system.to_owned();
    }
    format!(
        "{system}\n\nMarket data and broker tools are available for this turn; \
         call them instead of guessing at prices, screeners or account facts."
    )
}

/// The assistant turn that asked for the calls, in the shape the next
/// request must echo back.
fn assistant_message(completion: &ChatCompletion) -> Value {
    let calls: Vec<Value> = completion
        .tool_calls
        .iter()
        .map(|call| {
            json!({
                "id": call.id,
                "type": "function",
                "function": {"name": call.name, "arguments": arguments_text(&call.arguments)},
            })
        })
        .collect();
    json!({"role": "assistant", "content": completion.content, "tool_calls": calls})
}

/// The arguments as the wire wants them: a JSON string.
fn arguments_text(arguments: &Value) -> String {
    match arguments {
        Value::String(raw) => raw.clone(),
        other => other.to_string(),
    }
}

/// One tool call, answered with the text the model reads: the result, the
/// tool's own error, or the failure to reach it.
async fn execute_tool_call(
    state: &AppCore,
    discovered: &[DiscoveredTool],
    call: &ToolCall,
    client_ip: Option<&str>,
) -> String {
    let Some(entry) = discovered.iter().find(|entry| entry.tool.name == call.name) else {
        return format!("Unknown tool: {}", call.name);
    };
    let config = entry.service.config(state);
    let mut arguments = call.arguments.clone();
    if let Some(token) = client_ip.and_then(|ip| state_token(state, entry.service, ip)) {
        inject_token(&mut arguments, &entry.tool.input_schema, &token);
    }
    let bearer = bearer_for(state, entry.service, client_ip);
    match shed_mcp::call_tool(config, &call.name, &arguments, bearer.as_deref()).await {
        Ok(result) if result.is_error => {
            if result.text.trim().is_empty() {
                format!("The {} tool failed", call.name)
            } else {
                result.text
            }
        }
        Ok(result) => {
            if result.text.trim().is_empty() {
                "(no output)".to_owned()
            } else {
                result.text
            }
        }
        Err(error) => format!("The {} tool failed: {error}", call.name),
    }
}

/// The caller's cached token for this service, if they signed in.
fn state_token(state: &AppCore, service: Service, client_ip: &str) -> Option<String> {
    match service {
        Service::McpTrader => state.mcp_tokens().get(client_ip),
        Service::Mds => state.mds_tokens().get(client_ip),
    }
}

/// The bearer the service's MCP guard accepts: the market data service is
/// behind the estate password, McTrader's MCP is not.
fn bearer_for(state: &AppCore, service: Service, client_ip: Option<&str>) -> Option<String> {
    match service {
        Service::McpTrader => None,
        Service::Mds => client_ip.and_then(|ip| state.mds_tokens().get(ip)),
    }
}

/// `call_mctrader_mcp_tool`'s injection (`agent.py:2078-2090`): a tool that
/// declares a credential argument is given the session token, when the
/// caller holds one.
fn inject_token(arguments: &mut Value, schema: &Value, token: &str) {
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return;
    };
    let Some(map) = arguments.as_object_mut() else {
        return;
    };
    for key in shed_mcp::TOKEN_CANDIDATE_KEYS {
        if properties.contains_key(key) && !map.contains_key(key) {
            map.insert((*key).to_owned(), json!(token));
        }
    }
}

fn reply_text(completion: &ChatCompletion) -> String {
    let parsed = shed_chat::parse_model_json_content(&completion.content);
    let reply = text_or_empty(parsed.get("reply"));
    if reply.trim().is_empty() {
        completion.content.trim().to_owned()
    } else {
        reply
    }
}
