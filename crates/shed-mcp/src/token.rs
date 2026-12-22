//! The login result's shape: normalize a `tools/call` result the way
//! `utils/mcp.py` does, then pull the session token out of it.
//!
//! The extraction order is `extract_token_from_mcp_login_result`'s
//! (`utils/mcp.py:414`): credential-shaped keys first, then the summarized
//! text (most servers return a plain-text token), then structured content,
//! then the raw payload, then the content blocks — a block that parses as a
//! JSON object is searched for keys, any other block is the token itself.

use serde_json::Value;

/// Argument names a result may carry the credential under:
/// `MCP_TOKEN_ARGUMENT_CANDIDATES` plus `result`, the order
/// `extract_mcp_token_candidate` searches them in (`utils/mcp.py:19-25`).
/// The chat loop reads the same list to know which tool argument a session
/// token belongs in (`call_mctrader_mcp_tool`'s injection, `agent.py:2078`).
pub const TOKEN_CANDIDATE_KEYS: [&str; 6] = [
    "token",
    "authorization",
    "auth_token",
    "access_token",
    "jwt",
    "result",
];

/// `normalize_mcp_call_result` (`utils/mcp.py:118-128`).
#[derive(Debug, Clone)]
pub struct NormalizedCallResult {
    pub content: Vec<Value>,
    pub structured_content: Option<Value>,
    pub is_error: bool,
    pub text: String,
    pub raw: Value,
}

pub fn normalize_call_result(result: &Value) -> NormalizedCallResult {
    let content = result
        .get("content")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let text = summarize_text_content(&content);
    NormalizedCallResult {
        structured_content: first_present(result, &["structured_content", "structuredContent"])
            .cloned(),
        is_error: first_present(result, &["is_error", "isError"])
            .and_then(Value::as_bool)
            .unwrap_or(false),
        text,
        content,
        raw: result.clone(),
    }
}

/// `extract_token_from_mcp_login_result` (`utils/mcp.py:414-462`). The
/// normalized dict's own keys are never credential-shaped, so the direct
/// candidate search the source opens with has nothing to find here; the text
/// is where a plain-text token lands.
pub fn extract_login_token(result: &NormalizedCallResult) -> String {
    if !result.text.trim().is_empty() {
        return result.text.trim().to_owned();
    }
    if let Some(structured) = &result.structured_content {
        let found = extract_token_candidate(structured);
        if !found.is_empty() {
            return found;
        }
    }
    let found = extract_token_candidate(&result.raw);
    if !found.is_empty() {
        return found;
    }
    for block in &result.content {
        let Value::Object(map) = block else {
            continue;
        };
        if map.get("type").and_then(Value::as_str) != Some("text") {
            continue;
        }
        let candidate = map
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if candidate.is_empty() {
            continue;
        }
        if candidate.starts_with('{') && candidate.ends_with('}') {
            if let Ok(parsed) = serde_json::from_str::<Value>(candidate) {
                let found = extract_token_candidate(&parsed);
                if !found.is_empty() {
                    return found;
                }
            }
        } else {
            return candidate.to_owned();
        }
    }
    String::new()
}

/// `extract_mcp_token_candidate` (`utils/mcp.py:391-411`): the first
/// credential-looking string reachable from a payload, searching the
/// candidate keys in order and descending into nested objects.
fn extract_token_candidate(payload: &Value) -> String {
    let Value::Object(map) = payload else {
        return String::new();
    };
    for key in TOKEN_CANDIDATE_KEYS {
        match map.get(key) {
            Some(Value::String(text)) => {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_owned();
                }
            }
            Some(nested @ Value::Object(_)) => {
                let found = extract_token_candidate(nested);
                if !found.is_empty() {
                    return found;
                }
            }
            _ => {}
        }
    }
    String::new()
}

/// `_first_present` (`utils/mcp.py:55`): the first key the payload has.
fn first_present<'a>(payload: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|key| payload.get(*key))
}

/// `summarize_mcp_text_content` (`utils/mcp.py:108-116`): the text blocks
/// joined by a blank line, trimmed.
fn summarize_text_content(content: &[Value]) -> String {
    let parts: Vec<&str> = content
        .iter()
        .filter_map(|block| {
            let map = block.as_object()?;
            if map.get("type").and_then(Value::as_str) != Some("text") {
                return None;
            }
            let text = map.get("text").and_then(Value::as_str)?.trim();
            if text.is_empty() {
                return None;
            }
            Some(text)
        })
        .collect();
    parts.join("\n\n").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_plain_text_block_is_the_token() {
        let result = normalize_call_result(&json!({
            "content": [{"type": "text", "text": "  jwt-token  "}]
        }));
        assert_eq!(extract_login_token(&result), "jwt-token");
    }

    #[test]
    fn a_credential_key_in_the_raw_payload_is_found() {
        // The source searches the normalized dict's own keys first (never
        // credential-shaped), then the text, then structured content, then
        // the raw payload — a server that answers with a bare `token` key
        // and no text yields it from the raw search.
        let result = normalize_call_result(&json!({"token": "jwt-from-key"}));
        assert_eq!(extract_login_token(&result), "jwt-from-key");
    }

    #[test]
    fn a_nested_key_that_is_not_a_credential_name_is_not_followed() {
        let result = normalize_call_result(&json!({
            "structuredContent": {"session": {"access_token": "nested-jwt"}}
        }));
        // `session` is not a candidate key, so the descent stops there.
        assert_eq!(extract_login_token(&result), "");
    }

    #[test]
    fn a_json_text_block_is_returned_as_the_text_it_is() {
        // The source returns the summarized text before it ever searches
        // keys: a server that answers with a JSON body hands the whole body
        // over as the "token". Parity with the reference, not a taste.
        let result = normalize_call_result(&json!({
            "content": [{"type": "text", "text": r#"{"jwt": "json-jwt"}"#}]
        }));
        assert_eq!(extract_login_token(&result), r#"{"jwt": "json-jwt"}"#);
    }

    #[test]
    fn text_blocks_are_summarized_in_order() {
        let result = normalize_call_result(&json!({
            "content": [
                {"type": "text", "text": "first"},
                {"type": "image", "data": "x"},
                {"type": "text", "text": "second"},
            ]
        }));
        assert_eq!(result.text, "first\n\nsecond");
        assert_eq!(extract_login_token(&result), "first\n\nsecond");
    }

    #[test]
    fn the_error_flag_reads_either_spelling() {
        assert!(normalize_call_result(&json!({"is_error": true})).is_error);
        assert!(normalize_call_result(&json!({"isError": true})).is_error);
        assert!(!normalize_call_result(&json!({})).is_error);
    }

    #[test]
    fn a_result_with_nothing_credential_shaped_yields_no_token() {
        let result = normalize_call_result(&json!({"content": []}));
        assert_eq!(extract_login_token(&result), "");
    }
}
