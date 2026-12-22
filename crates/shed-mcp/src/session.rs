//! One streamable-http MCP session: the handshake, then JSON-RPC requests.
//!
//! The posts mirror what `run_mctrader_mcp_session` (`agent.py:1846`) does
//! through the Python `mcp` client — `initialize`, then the
//! `notifications/initialized` notification, then whatever the caller asks
//! for — and the response reading covers both shapes a streamable-http
//! server may answer with: a plain JSON body, or an SSE stream whose
//! `data:` line carries the JSON-RPC response.

use futures_util::StreamExt;
use serde_json::{json, Value};

/// The protocol version the Python client negotiates on the wire.
pub const PROTOCOL_VERSION: &str = "2025-03-26";
const CLIENT_NAME: &str = "entity-in-the-shed";
const CLIENT_VERSION: &str = "0.1.0";
pub const SESSION_HEADER: &str = "mcp-session-id";

/// An initialised session: the server's session id, the bearer the server's
/// guard accepts (MDS's MCP surface is behind the estate password), and the
/// request counter JSON-RPC ids come from.
pub struct Session {
    client: reqwest::Client,
    url: String,
    session_id: Option<String>,
    bearer: Option<String>,
    next_id: i64,
}

impl Session {
    /// `initialize` plus the `notifications/initialized` notification: the
    /// handshake every session opens with, before any tool call.
    pub async fn connect(url: &str, bearer: Option<&str>) -> Result<Self, String> {
        let mut session = Session {
            client: reqwest::Client::new(),
            url: url.to_owned(),
            session_id: None,
            bearer: bearer.map(str::to_owned),
            next_id: 1,
        };
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": session.next_id,
            "method": "initialize",
            "params": {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": CLIENT_NAME, "version": CLIENT_VERSION},
            },
        });
        session.next_id += 1;
        let response = session.post(&initialize).await?;
        session.session_id = session_header(&response);
        session.read(response, session.next_id - 1).await?;
        let notification = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        session.post(&notification).await?;
        Ok(session)
    }

    /// One JSON-RPC request; the `result` payload of its envelope.
    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let response = self.post(&payload).await?;
        self.read(response, id).await
    }

    async fn post(&self, payload: &Value) -> Result<reqwest::Response, String> {
        let mut request = self
            .client
            .post(&self.url)
            .header(
                reqwest::header::ACCEPT,
                "application/json, text/event-stream",
            )
            .json(payload);
        if let Some(session_id) = &self.session_id {
            request = request.header(SESSION_HEADER, session_id);
        }
        if let Some(bearer) = &self.bearer {
            request = request.header(reqwest::header::AUTHORIZATION, format!("Bearer {bearer}"));
        }
        let response = request
            .send()
            .await
            .map_err(|error| format!("MCP request to {} failed: {error}", self.url))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!(
                "MCP request to {} failed with status {status}",
                self.url
            ));
        }
        Ok(response)
    }

    async fn read(&self, response: reqwest::Response, id: i64) -> Result<Value, String> {
        read_response(response, id).await
    }
}

fn session_header(response: &reqwest::Response) -> Option<String> {
    response
        .headers()
        .get(SESSION_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

async fn read_response(response: reqwest::Response, id: i64) -> Result<Value, String> {
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_lowercase();
    if content_type.contains("text/event-stream") {
        read_sse_response(response, id).await
    } else {
        let bytes = response
            .bytes()
            .await
            .map_err(|error| format!("MCP response body unreadable: {error}"))?;
        let payload: Value = serde_json::from_slice(&bytes)
            .map_err(|error| format!("MCP response was not JSON: {error}"))?;
        envelope_result(payload, id)
    }
}

/// Read the SSE stream until the response for `id` arrives. The stream is
/// event-delimited (`\n\n`); each event's `data:` line carries one JSON-RPC
/// payload, and the first one whose envelope answers our id is the response.
async fn read_sse_response(response: reqwest::Response, id: i64) -> Result<Value, String> {
    let mut stream = response.bytes_stream();
    let mut buffer = String::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| format!("MCP response stream failed: {error}"))?;
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(separator) = buffer.find("\n\n") {
            let event: String = buffer[..separator].into();
            buffer.drain(..separator + 2);
            if let Some(result) = event_result(&event, id) {
                return result;
            }
        }
    }
    if let Some(result) = event_result(&buffer, id) {
        return result;
    }
    Err("The MCP stream ended before the response arrived".to_owned())
}

fn event_result(event: &str, id: i64) -> Option<Result<Value, String>> {
    for line in event.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() {
            continue;
        }
        if let Ok(payload) = serde_json::from_str::<Value>(data) {
            return Some(envelope_result(payload, id));
        }
    }
    None
}

/// The JSON-RPC envelope's answer: the `error`'s message when the server
/// refused, otherwise the `result` payload.
fn envelope_result(payload: Value, id: i64) -> Result<Value, String> {
    if let Some(error) = payload.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("MCP request failed");
        return Err(message.to_owned());
    }
    if let Some(found) = payload.get("id").and_then(Value::as_i64) {
        if found != id {
            return Err(format!(
                "MCP response id {found} does not match request id {id}"
            ));
        }
    }
    payload
        .get("result")
        .cloned()
        .ok_or_else(|| "MCP response carried no result".to_owned())
}
