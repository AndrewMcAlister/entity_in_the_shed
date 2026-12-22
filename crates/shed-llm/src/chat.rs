//! One non-streaming OpenAI-compatible chat completion.
//!
//! The streaming ladder lives in [`crate::stream`]. This module is the plain
//! request/response path used by the first browser-chat route: build the body,
//! ask the engine, and parse `choices[0].message.content` with the same
//! fallbacks as the Python reference.

use std::time::Duration;

use reqwest::Method;
use serde_json::{json, Value};
use shed_json::parse_json_response_strict;
use shed_text::{safe_body_snippet, text_or_empty};

use crate::request_id::new_request_id;
use crate::retry::{LmRequestError, LmTransport};

const CHAT_PATH: &str = "/v1/chat/completions";
const PURPOSE: &str = "chat completion";

#[derive(Debug)]
pub struct ChatCompletion {
    pub content: String,
    pub finish_reason: String,
    pub usage: Value,
    /// The tool calls the model asked for, in the order it asked for them.
    pub tool_calls: Vec<ToolCall>,
}

/// One `choices[0].message.tool_calls[]` entry: the id the follow-up
/// `role:"tool"` message answers, the tool's name, and its arguments —
/// the wire's JSON *string*, parsed, or the raw string when it is not JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

pub fn chat_url(transport: &LmTransport) -> String {
    format!("{}{CHAT_PATH}", transport.host())
}

pub async fn call_chat_completion(
    transport: &LmTransport,
    payload: &Value,
    timeout: Option<Duration>,
) -> Result<ChatCompletion, LmRequestError> {
    let url = chat_url(transport);
    let request_id = new_request_id();
    let timeout = timeout.unwrap_or(Duration::from_secs(
        transport.engine().reply_timeout_seconds.unwrap_or(500) as u64,
    ));
    let response = transport
        .call_json(&request_id, Method::POST, &url, timeout, PURPOSE, payload)
        .await?;
    let status = response.status();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let body = response
        .text()
        .await
        .map_err(|error| LmRequestError::new(PURPOSE, error))?;

    if status.as_u16() >= 400 {
        return Err(LmRequestError::new(
            PURPOSE,
            format!(
                "LM Engine returned {} with content_type {}: {}",
                status.as_u16(),
                content_type,
                safe_body_snippet(&body)
            ),
        ));
    }

    let parsed = parse_json_response_strict(
        "LM Engine chat completion",
        status.as_u16(),
        &content_type,
        &body,
    )
    .map_err(|error| LmRequestError::new(PURPOSE, error))?;
    Ok(parse_chat_completion(&parsed))
}

fn parse_chat_completion(payload: &Value) -> ChatCompletion {
    let choice = payload
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first());
    let content = choice
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .filter(|content| !content.is_null())
        .map(|content| text_or_empty(Some(content)))
        .filter(|content| !content.trim().is_empty())
        .unwrap_or_else(|| "{}".to_owned());
    ChatCompletion {
        content,
        finish_reason: choice
            .and_then(|choice| choice.get("finish_reason"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        usage: payload.get("usage").cloned().unwrap_or_else(|| json!({})),
        tool_calls: parse_tool_calls(choice),
    }
}

fn parse_tool_calls(choice: Option<&Value>) -> Vec<ToolCall> {
    choice
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("tool_calls"))
        .and_then(Value::as_array)
        .map(|calls| calls.iter().filter_map(parse_tool_call).collect())
        .unwrap_or_default()
}

fn parse_tool_call(call: &Value) -> Option<ToolCall> {
    let function = call.get("function")?;
    let name = function
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if name.is_empty() {
        return None;
    }
    let raw = function
        .get("arguments")
        .and_then(Value::as_str)
        .unwrap_or("{}");
    Some(ToolCall {
        id: call
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        name: name.to_owned(),
        arguments: serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned())),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_response_without_choices_uses_the_reference_fallback() {
        let completion = parse_chat_completion(&json!({}));
        assert_eq!(completion.content, "{}");
        assert_eq!(completion.finish_reason, "");
        assert_eq!(completion.usage, json!({}));
    }

    #[test]
    fn content_and_finish_reason_come_from_the_first_choice() {
        let completion = parse_chat_completion(&json!({
            "choices": [{"message": {"content": "Hello"}, "finish_reason": "stop"}],
            "usage": {"completion_tokens": 3}
        }));
        assert_eq!(completion.content, "Hello");
        assert_eq!(completion.finish_reason, "stop");
        assert_eq!(completion.usage["completion_tokens"], json!(3));
    }

    #[test]
    fn tool_calls_come_from_the_first_choice() {
        let completion = parse_chat_completion(&json!({
            "choices": [{
                "message": {
                    "content": null,
                    "tool_calls": [
                        {"id": "call_1", "type": "function",
                         "function": {"name": "get_prices", "arguments": "{\"symbols\": [\"AAPL\"]}"}},
                        {"id": "call_2", "type": "function",
                         "function": {"name": "screen_market", "arguments": "{}"}}
                    ]
                },
                "finish_reason": "tool_calls"
            }]
        }));
        assert_eq!(completion.tool_calls.len(), 2);
        assert_eq!(completion.tool_calls[0].id, "call_1");
        assert_eq!(completion.tool_calls[0].name, "get_prices");
        assert_eq!(
            completion.tool_calls[0].arguments,
            json!({"symbols": ["AAPL"]}),
            "the wire's JSON string is parsed"
        );
        assert_eq!(completion.tool_calls[1].arguments, json!({}));
    }

    #[test]
    fn a_malformed_tool_call_is_dropped_and_unparseable_arguments_survive_as_text() {
        let completion = parse_chat_completion(&json!({
            "choices": [{
                "message": {
                    "tool_calls": [
                        {"id": "x", "function": {"name": "", "arguments": "{}"}},
                        {"id": "y", "function": {"name": "get_prices", "arguments": "not json"}}
                    ]
                }
            }]
        }));
        assert_eq!(
            completion.tool_calls.len(),
            1,
            "a nameless call is not a call"
        );
        assert_eq!(
            completion.tool_calls[0].arguments,
            json!("not json"),
            "unparseable arguments are kept verbatim for the server to refuse"
        );
    }

    #[test]
    fn a_reply_without_tool_calls_has_none() {
        let completion = parse_chat_completion(&json!({
            "choices": [{"message": {"content": "Hello"}, "finish_reason": "stop"}]
        }));
        assert!(completion.tool_calls.is_empty());
    }

    #[test]
    fn blank_content_uses_the_reference_fallback() {
        let completion = parse_chat_completion(&json!({
            "choices": [{"message": {"content": "  "}, "finish_reason": "length"}]
        }));
        assert_eq!(completion.content, "{}");
        assert_eq!(completion.finish_reason, "length");
    }
}
